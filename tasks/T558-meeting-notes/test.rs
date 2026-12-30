//! T558: the notes of a meeting: everybody in its room writes one text; who was not the first to save is told so and loses
//! nothing; a line in the room when there are notes; the same after a restart; and only for the people who may.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::meeting_notes::{Notes, NotesAsk, decode_notes};
use crewcraft_proto::message::MAX_BODY;
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_MEETINGS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::room_details::{ARCHIVED, Detail};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_NO_SUCH_MEETING};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::meetings::{Draft, MeetingError};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const GUS: &str = "gus@example.org";

/// A server with a meeting in a room of Ana, Bo and the guest Gus.
fn planned(name: &str) -> (PathBuf, DurableServer, String, u64) {
    let path = std::env::temp_dir().join(format!("t558-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Project").unwrap();
    server.add_member(&room, ANA, BO, Role::Member).unwrap();
    server.add_member(&room, ANA, GUS, Role::Guest).unwrap();
    let draft = Draft { title: "Budget", start_ms: T0 + 3_600_000, duration: 30, agenda: "" };
    let meeting = server.schedule_meeting(&room, ANA, &draft, T0).unwrap();
    (path, server, room, meeting)
}

/// How many lines the room has.
fn head(server: &DurableServer, room: &str) -> u64 {
    server.server().room(room).unwrap().head()
}

#[test]
fn everybody_in_the_room_writes_one_text() {
    let (path, mut server, room, meeting) = planned("text");
    assert_eq!(server.meeting_notes(BO, meeting), Ok(None));
    let before = head(&server, &room);
    assert_eq!(server.save_meeting_notes(BO, meeting, 0, "Paint", T0 + 1), Ok(1));
    assert_eq!(head(&server, &room), before + 1, "the room is told that there are notes");
    // Ana had read them before Bo saved: nothing of either is lost.
    assert_eq!(server.save_meeting_notes(ANA, meeting, 0, "Doors", T0 + 2), Err(MeetingError::Conflict));
    assert_eq!(server.save_meeting_notes(ANA, meeting, 1, "Paint\nDoors", T0 + 3), Ok(2));
    assert_eq!(server.save_meeting_notes(BO, meeting, 2, "Paint\nDoors", T0 + 4), Ok(2), "the same text changes nothing");
    assert_eq!(head(&server, &room), before + 1, "and not again for every change");

    // During and after the meeting too.
    let (_, call) = server.join_meeting(ANA, meeting, T0 + 5).unwrap();
    server.call_leave(&room, ANA, call, T0 + 6).unwrap();
    assert_eq!(server.save_meeting_notes(BO, meeting, 2, "", T0 + 7), Ok(3), "they can be emptied");
    assert_eq!(server.save_meeting_notes(ANA, meeting, 3, "Roof\tNorth", T0 + 8), Ok(4));
    let kept = Notes { version: 4, by: ANA.into(), at_ms: T0 + 8, text: "Roof\tNorth".into() };
    for _ in 0..2 {
        assert_eq!(server.meeting_notes(GUS, meeting), Ok(Some(&kept)));
        assert_eq!(head(&server, &room), before + 1 + 2, "the call's two lines came after");
        drop(server);
        server = DurableServer::open(&path).unwrap();
    }
    fs::remove_file(&path).unwrap();
}

#[test]
fn who_may_not_write_changes_nothing() {
    let (path, mut server, room, meeting) = planned("refused");
    server.save_meeting_notes(ANA, meeting, 0, "Paint", T0 + 1).unwrap();
    let mut save = |who: &str, meeting: u64, text: &str| server.save_meeting_notes(who, meeting, 1, text, T0 + 2);
    assert_eq!(save(GUS, meeting, "x"), Err(MeetingError::NotAllowed));
    for (who, meeting) in [("stranger@example.org", meeting), (ANA, meeting + 1)] {
        assert_eq!(save(who, meeting, "x"), Err(MeetingError::NoSuchMeeting));
    }
    for text in ["bell\u{7}", &"x".repeat(MAX_BODY + 1)] {
        assert_eq!(save(ANA, meeting, text), Err(MeetingError::BadField));
    }
    assert_eq!(server.meeting_notes("stranger@example.org", meeting), Err(MeetingError::NoSuchMeeting));

    let draft = Draft { title: "Party", start_ms: T0 + 3_600_000, duration: 30, agenda: "" };
    let party = server.schedule_meeting(&room, ANA, &draft, T0).unwrap();
    server.cancel_meeting(&room, ANA, party, 1, T0 + 3).unwrap();
    assert_eq!(server.save_meeting_notes(ANA, party, 0, "x", T0 + 4), Err(MeetingError::NotAllowed));
    server.describe_room(ANA, &room, Detail::Archived, ARCHIVED, T0 + 5).unwrap();
    assert_eq!(server.save_meeting_notes(ANA, meeting, 1, "x", T0 + 6), Err(MeetingError::NotAllowed));
    assert_eq!(server.meeting_notes(BO, meeting).unwrap().unwrap().text, "Paint", "an archived room is read");
    fs::remove_file(&path).unwrap();
}

#[test]
fn a_client_that_has_them_is_not_sent_them_again() {
    let (path, mut server, _, meeting) = planned("wire");
    let mut ask = |connection: &mut Connection, request: Request| {
        let request = encode(&encode_request(1, &request).unwrap()).unwrap();
        let out = connection.receive_durable(&mut server, &request, T0 + 9).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&out);
        let answer = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1;
        (answer, decoder.next_frame().unwrap().map(|frame| decode_notes(&frame).unwrap().1.text))
    };
    let read = |known| Request::MeetingNotes(NotesAsk::Read { meeting, known });
    let save = |version, text: &str| Request::MeetingNotes(NotesAsk::Save { meeting, version, text: text.into() });
    let ok = |cursor| Response::Ok { cursor };
    let mut bo = Connection::with_features(BO, FEATURE_CALLS | FEATURE_MEETINGS | FEATURE_MORE);
    assert!(matches!(ask(&mut bo, read(0)).0, Response::Error { .. }), "not before it agreed to them");
    ask(&mut bo, Request::MoreFeatures { features: more::ALL });
    assert_eq!(ask(&mut bo, read(0)), (ok(0), None));
    assert_eq!(ask(&mut bo, save(0, "Paint")), (ok(1), None));
    assert_eq!(ask(&mut bo, read(1)), (ok(1), None));
    assert_eq!(ask(&mut bo, read(0)), (ok(1), Some("Paint".into())));
    assert!(matches!(ask(&mut bo, save(0, "x")).0, Response::Error { code: E_CONFLICT, .. }));
    let other = Request::MeetingNotes(NotesAsk::Read { meeting: 99, known: 0 });
    assert!(matches!(ask(&mut bo, other).0, Response::Error { code: E_NO_SUCH_MEETING, .. }));
    // A client without meetings has no use for them.
    let mut plain = Connection::with_features(BO, FEATURE_CALLS | FEATURE_MORE);
    ask(&mut plain, Request::MoreFeatures { features: more::ALL });
    for request in [read(0), save(1, "x")] {
        assert!(matches!(ask(&mut plain, request).0, Response::Error { .. }));
    }
    fs::remove_file(&path).unwrap();
}
