//! T557: who came to a meeting: over all its calls, with the time somebody was away in between left out, and the guests who
//! were let in; the same after a restart; and only for the people of its room, in a client that agreed to it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;

use crewcraft_proto::attendance::{Attendance, Attended, decode_attendance};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::guest::{GuestDecision, GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_MEETINGS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::GuestEntrance;
use crewcraft_server_core::meetings::{Draft, MeetingError};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const PEER: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1));

fn at(minutes: u64) -> u64 {
    T0 + minutes * MINUTE
}

/// A server with a room of Ana, Bo and Cy.
fn project(name: &str) -> (PathBuf, DurableServer, String) {
    let path = std::env::temp_dir().join(format!("t557-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut server = DurableServer::open(&path).unwrap();
    let room = server.create_room(ANA, "Project").unwrap();
    for person in [BO, CY] {
        server.add_member(&room, ANA, person, Role::Member).unwrap();
    }
    (path, server, room)
}

fn member(name: &str, came: u64, left: Option<u64>, stayed: u64) -> Attended {
    Attended { name: name.into(), guest: false, came_ms: at(came), left_ms: left.map(at), stayed_ms: stayed * MINUTE }
}

/// Keep `person` in the call from one minute to another: without this the server takes them out.
fn stay(server: &mut DurableServer, room: &str, person: &str, call: u64, from: u64, to: u64) {
    for minute in from..=to {
        server.call_heartbeat(room, person, call, at(minute)).unwrap();
    }
}

#[test]
fn who_came_is_told_over_all_calls_of_a_meeting_and_after_a_restart() {
    let (path, mut server, room) = project("staff");
    let draft = Draft { title: "Budget", start_ms: at(5), duration: 30, agenda: "" };
    let meeting = server.schedule_meeting(&room, ANA, &draft, T0).unwrap();
    assert_eq!(server.attendance(BO, meeting, at(1)), Ok(Attendance::default()), "nobody has joined");

    // Bo is away for a minute, and everybody comes back for a second call of the same meeting.
    let (_, first) = server.join_meeting(ANA, meeting, at(5)).unwrap();
    server.join_meeting(BO, meeting, at(6)).unwrap();
    server.call_leave(&room, BO, first, at(6) + 30_000).unwrap();
    stay(&mut server, &room, ANA, first, 6, 7);
    server.join_meeting(BO, meeting, at(7) + 30_000).unwrap();
    stay(&mut server, &room, ANA, first, 8, 8);
    server.call_leave(&room, BO, first, at(8)).unwrap();
    server.call_leave(&room, ANA, first, at(9)).unwrap();
    let (_, second) = server.join_meeting(BO, meeting, at(20)).unwrap();
    assert_ne!(first, second);
    // A call that is not of the meeting is not in it.
    let goes_on = Attendance { started_ms: at(5), ended_ms: None, people: vec![member(ANA, 5, Some(9), 4), member(BO, 6, None, 2)], more: false };
    assert_eq!(server.attendance(CY, meeting, at(21)), Ok(goes_on));
    server.call_leave(&room, BO, second, at(22)).unwrap();
    let other = server.call_start(&room, CY, true, at(30)).unwrap();
    server.call_leave(&room, CY, other, at(31)).unwrap();

    let over =
        Attendance { started_ms: at(5), ended_ms: Some(at(22)), people: vec![member(ANA, 5, Some(9), 4), member(BO, 6, Some(22), 3)], more: false };
    for _ in 0..2 {
        assert_eq!(server.attendance(CY, meeting, at(40)), Ok(over.clone()));
        assert_eq!(server.attendance("stranger@example.org", meeting, at(40)), Err(MeetingError::NoSuchMeeting));
        drop(server);
        server = DurableServer::open(&path).unwrap();
    }
    fs::remove_file(&path).unwrap();
}

#[test]
fn guests_are_listed_from_when_they_were_let_in() {
    let (path, mut server, room) = project("guests");
    let draft = |lobby, start| GuestMeetingDraft {
        room: room.clone(),
        start_ms: at(start),
        duration: 30,
        title: "Visit".into(),
        agenda: String::new(),
        host_name: "Ana".into(),
        expires_ms: at(24 * 60),
        lobby,
        confirm_direct: !lobby,
    };
    let GuestReply::Created { lobby, code } = server.guest_meeting_save(ANA, &GuestMeetingChange::Create(draft(true, 5)), T0).unwrap() else {
        panic!()
    };
    let meeting = lobby.meeting;
    let mut proofs = Vec::new();
    for (minute, name) in [(1, "Early"), (1, "Vera"), (1, "Walt"), (1, "Xena"), (1, "Yuri")] {
        proofs.push(server.guest_entrance(|| at(minute)).knock(PEER, &code.0, name).unwrap().proof);
    }
    let decide = |server: &mut DurableServer, guest: usize, decision, minute| {
        let revision = server.guest_lobby(ANA, meeting, at(minute)).unwrap().revision;
        server.guest_lobby_decide(ANA, meeting, proofs[guest].guest, revision, decision, at(minute)).unwrap();
    };
    // Early was let in and removed before anybody of the room came; Vera was let in before that and stayed; Walt was removed;
    // Xena was turned away; Yuri left by himself.
    decide(&mut server, 0, GuestDecision::Admit, 2);
    decide(&mut server, 0, GuestDecision::Remove, 3);
    decide(&mut server, 1, GuestDecision::Admit, 3);
    let (_, call) = server.join_meeting(ANA, meeting, at(5)).unwrap();
    stay(&mut server, &room, ANA, call, 6, 6);
    decide(&mut server, 2, GuestDecision::Admit, 6);
    decide(&mut server, 3, GuestDecision::Decline, 6);
    decide(&mut server, 4, GuestDecision::Admit, 6);
    stay(&mut server, &room, ANA, call, 7, 7);
    decide(&mut server, 2, GuestDecision::Remove, 7);
    stay(&mut server, &room, ANA, call, 8, 8);
    server.guest_entrance(|| at(8)).leave(PEER, &proofs[4]).unwrap();
    stay(&mut server, &room, ANA, call, 9, 9);

    let guest = |name: &str, came: u64, left: Option<u64>, stayed: u64| Attended { guest: true, ..member(name, came, left, stayed) };
    let there = server.attendance(BO, meeting, at(9)).unwrap();
    assert_eq!(there.people.iter().find(|person| person.name == "Vera"), Some(&guest("Vera", 5, None, 4)));
    server.call_leave(&room, ANA, call, at(10)).unwrap();
    // Removing Vera when the meeting is over changes nothing.
    decide(&mut server, 1, GuestDecision::Remove, 12);
    let mut people = vec![guest("Vera", 5, Some(10), 5), member(ANA, 5, Some(10), 5), guest("Walt", 6, Some(7), 1), guest("Yuri", 6, Some(8), 2)];
    people.sort_by(|a, b| (a.came_ms, &a.name).cmp(&(b.came_ms, &b.name)));
    for _ in 0..2 {
        let told = server.attendance(BO, meeting, at(50)).unwrap();
        assert_eq!(told, Attendance { started_ms: at(5), ended_ms: Some(at(10)), people: people.clone(), more: false });
        drop(server);
        server = DurableServer::open(&path).unwrap();
    }

    // Without a lobby a guest is let in at once.
    let GuestReply::Created { lobby, code } = server.guest_meeting_save(ANA, &GuestMeetingChange::Create(draft(false, 50)), at(50)).unwrap() else {
        panic!()
    };
    server.join_meeting(ANA, lobby.meeting, at(51)).unwrap();
    server.guest_entrance(|| at(52)).knock(PEER, &code.0, "Zoe").unwrap();
    assert_eq!(server.attendance(BO, lobby.meeting, at(52)).unwrap().people, vec![member(ANA, 51, None, 1), guest("Zoe", 52, None, 0)]);
    fs::remove_file(&path).unwrap();
}

#[test]
fn only_a_client_that_agreed_to_it_may_ask() {
    let (path, mut server, room) = project("wire");
    let draft = Draft { title: "Budget", start_ms: at(5), duration: 30, agenda: "" };
    let meeting = server.schedule_meeting(&room, ANA, &draft, T0).unwrap();
    server.join_meeting(ANA, meeting, at(5)).unwrap();
    let mut ask = |connection: &mut Connection, request: &Request| {
        let out = connection.receive_durable(&mut server, &encode(&encode_request(1, request).unwrap()).unwrap(), at(6)).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&out);
        let answer = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1;
        (answer, decoder.next_frame().unwrap())
    };
    let (known, unknown) = (Request::Attendance { meeting }, Request::Attendance { meeting: meeting + 1 });
    let mut bo = Connection::with_features(BO, FEATURE_CALLS | FEATURE_MEETINGS | FEATURE_MORE);
    assert!(matches!(ask(&mut bo, &known).0, Response::Error { .. }));
    ask(&mut bo, &Request::MoreFeatures { features: more::ALL });
    let (answer, frame) = ask(&mut bo, &known);
    assert_eq!(answer, Response::Ok { cursor: 1 });
    let (id, attendance) = decode_attendance(&frame.unwrap()).unwrap();
    assert_eq!((id, attendance.people), (1, vec![member(ANA, 5, None, 1)]));
    assert!(matches!(ask(&mut bo, &unknown).0, Response::Error { .. }));
    // A client without meetings has no use for it.
    let mut plain = Connection::with_features(BO, FEATURE_CALLS | FEATURE_MORE);
    ask(&mut plain, &Request::MoreFeatures { features: more::ALL });
    assert!(matches!(ask(&mut plain, &known).0, Response::Error { .. }));
    fs::remove_file(&path).unwrap();
}
